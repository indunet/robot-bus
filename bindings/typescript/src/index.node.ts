/**
 * Node.js entry: napi-rs native binding + typed helpers.
 * Also re-exports WsNode for pure WebSocket RPC clients on Node without ZMQ.
 */

import { loadNative } from "./native.js";
import { decode, encode, type MessageType } from "./typed.js";
import type {
  ActionClient as NativeActionClient,
  ActionHandler,
  ActionServerHandle,
  JsCallbackGroup as NativeCallbackGroup,
  GoalHandle as NativeGoalHandle,
  Node as NativeNode,
  ServiceClient as NativeServiceClient,
  TopicPublisher as NativeTopicPublisher,
} from "./native-types.js";

export interface TopicQos {
  depth?: number;
  transientLocal?: boolean;
}

type TopicQosArgument = number | TopicQos;

function topicQosArgs(qos: TopicQosArgument | undefined): [number?, boolean?] {
  return typeof qos === "number" ? [qos] : [qos?.depth, qos?.transientLocal];
}

export * from "./native-types.js";
export { encode, decode, type MessageType } from "./typed.js";
export * as consoleTopics from "./console-topics.js";
export {
  WsNode,
  WsServiceClient,
  WsActionClient,
  WsGoalHandle,
  TypedWsServiceClient,
  TypedWsActionClient,
  WsRpcError,
  actionErrorFromBody,
  rpcCodeFromStatus,
  DEFAULT_WS_URL,
  type WsActionEvent,
  type WsSendGoalOptions,
  type WsRpcCode,
} from "./ws-node.js";

const native = loadNative();

export const Publisher = native.Publisher;
export const Subscriber = native.Subscriber;
export const ShutdownHandle = native.ShutdownHandle;
export const TimerHandle = native.TimerHandle;
export const Context = native.Context;
export const JsCallbackGroupType = native.JsCallbackGroupType;
export const CallbackGroupType = native.JsCallbackGroupType;
export const JsCallbackGroup = native.JsCallbackGroup;
export const CallbackGroup = native.JsCallbackGroup;
export const SingleThreadedExecutor = native.SingleThreadedExecutor;
export const MultiThreadedExecutor = native.MultiThreadedExecutor;
export const RobotBusBroker = native.RobotBusBroker;
export const messageXsubEndpoint = native.messageXsubEndpoint;
export const messageXpubEndpoint = native.messageXpubEndpoint;
export const runBroker = native.runBroker;
export const __version__ = native.getVersion();
/** Create an offline typed TF buffer (no listener). */

export class TypedTopicPublisher<T extends object> {
  constructor(
    private readonly inner: NativeTopicPublisher,
    private readonly msgType: MessageType<T>,
  ) {}

  get topic(): string {
    return this.inner.topic;
  }

  publish(message: T): void {
    this.inner.publish(Buffer.from(encode(this.msgType, message)));
  }
}

export class TypedServiceClient<Req extends object, Res extends object> {
  constructor(
    private readonly inner: NativeServiceClient,
    private readonly requestType: MessageType<Req>,
    private readonly responseType: MessageType<Res>,
  ) {}

  get serviceName(): string {
    return this.inner.serviceName;
  }

  serviceIsReady(): boolean {
    return this.inner.serviceIsReady();
  }

  waitForService(timeout?: number): boolean {
    return this.inner.waitForService(timeout);
  }

  call(request: Req, timeout?: number): Res {
    const raw = this.inner.call(
      Buffer.from(encode(this.requestType, request)),
      timeout,
    );
    const reply = decode(this.responseType, raw);
    if (!reply) {
      throw new Error(`service ${this.serviceName} response decode failed`);
    }
    return reply;
  }
}

export class TypedActionClient<
  Goal extends object,
  Feedback extends object,
  Result extends object,
> {
  constructor(
    private readonly inner: NativeActionClient,
    private readonly goalType: MessageType<Goal>,
    private readonly feedbackType: MessageType<Feedback>,
    private readonly resultType: MessageType<Result>,
  ) {}

  get actionName(): string {
    return this.inner.actionName;
  }

  actionServerIsReady(): boolean {
    return this.inner.actionServerIsReady();
  }

  waitForActionServer(timeout?: number): boolean {
    return this.inner.waitForActionServer(timeout);
  }

  sendGoal(
    goal: Goal,
    options: TypedSendGoalOptions<Feedback> = {},
  ): TypedActionGoalHandle<Result> {
    const raw = this.inner.sendGoal(Buffer.from(encode(this.goalType, goal)), {
      goalId: options.goalId,
      timeoutSeconds: options.timeoutSeconds,
      onFeedback: options.onFeedback
        ? (event) => {
            const feedback = decode(this.feedbackType, event.body);
            if (!feedback) {
              throw new Error(`action ${this.actionName} feedback decode failed`);
            }
            options.onFeedback?.(feedback);
          }
        : undefined,
    });
    return new TypedActionGoalHandle(raw, this.resultType);
  }
}

export interface TypedSendGoalOptions<Feedback> {
  goalId?: string;
  timeoutSeconds?: number;
  onFeedback?: (feedback: Feedback) => void;
}

export class TypedActionGoalHandle<Result extends object> {
  constructor(
    private readonly inner: NativeGoalHandle,
    private readonly resultType: MessageType<Result>,
  ) {}

  get goalId(): string {
    return this.inner.goalId;
  }

  get actionName(): string {
    return this.inner.actionName;
  }

  async result(): Promise<Result> {
    const event = await this.inner.result();
    const result = decode(this.resultType, event.body);
    if (!result) {
      throw new Error(`action ${this.actionName} result decode failed`);
    }
    return result;
  }

  cancel(body?: Buffer): void {
    this.inner.cancel(body);
  }
}

/** Thin wrapper adding optional typed create_* overloads. */
export class Node {
  private readonly inner: NativeNode;

  constructor(
    name: string,
    host?: string,
    transport?: string,
    wsUrl?: string,
    messageXsub?: string,
    messageXpub?: string,
    serviceFrontend?: string,
    serviceBackend?: string,
    actionBackend?: string,
    actionFrontend?: string,
  );
  constructor(inner: NativeNode);
  constructor(
    nameOrInner: string | NativeNode,
    host?: string,
    transport?: string,
    wsUrl?: string,
    messageXsub?: string,
    messageXpub?: string,
    serviceFrontend?: string,
    serviceBackend?: string,
    actionBackend?: string,
    actionFrontend?: string,
  ) {
    if (typeof nameOrInner === "string") {
      this.inner = new native.Node(
        nameOrInner,
        host,
        transport,
        wsUrl,
        messageXsub,
        messageXpub,
        serviceFrontend,
        serviceBackend,
        actionBackend,
        actionFrontend,
      );
    } else {
      this.inner = nameOrInner;
    }
  }

  static tcp(name: string, host?: string): Node {
    return new Node(native.Node.tcp(name, host));
  }

  static ipc(name: string, path?: string): Node {
    return new Node(native.Node.ipc(name, path));
  }

  static inproc(name: string, prefix?: string): Node {
    return new Node(native.Node.inproc(name, prefix));
  }

  static inprocWithContext(
    context: import("./native-types.js").Context,
    name: string,
    prefix?: string,
  ): Node {
    return new Node(native.Node.inprocWithContext(context, name, prefix));
  }

  static withContext(
    context: import("./native-types.js").Context,
    name: string,
    host?: string,
    transport?: string,
    wsUrl?: string,
    messageXsub?: string,
    messageXpub?: string,
    serviceFrontend?: string,
    serviceBackend?: string,
    actionBackend?: string,
    actionFrontend?: string,
  ): Node {
    return new Node(
      native.Node.withContext(
        context,
        name,
        host,
        transport,
        wsUrl,
        messageXsub,
        messageXpub,
        serviceFrontend,
        serviceBackend,
        actionBackend,
        actionFrontend,
      ),
    );
  }

  static ws(name: string): Node {
    return new Node(native.Node.ws(name));
  }

  static wsAt(name: string, url: string): Node {
    return new Node(native.Node.wsAt(name, url));
  }

  static discover(
    name: string,
    options?: import("./native-types.js").DiscoverNodeOptions,
  ): Node {
    return new Node(native.Node.discover(name, options));
  }

  get name(): string {
    return this.inner.name;
  }

  get connectionState(): string {
    return this.inner.connectionState;
  }

  waitForBroker(timeoutSeconds?: number): boolean {
    return this.inner.waitForBroker(timeoutSeconds);
  }

  addOnConnectionEvent(
    callback: (oldState: string, next: string, reason: string) => void,
  ): void {
    this.inner.addOnConnectionEvent(callback);
  }

  createCallbackGroup(kind: import("./native-types.js").JsCallbackGroupType) {
    return this.inner.createCallbackGroup(kind);
  }

  createPublisher(topic: string, qos?: TopicQosArgument): NativeTopicPublisher;
  createPublisher<T extends object>(
    topic: string,
    msgType: MessageType<T>,
    qos?: TopicQosArgument,
  ): TypedTopicPublisher<T>;
  createPublisher<T extends object>(
    topic: string,
    msgTypeOrQos?: MessageType<T> | TopicQosArgument,
    qos?: TopicQosArgument,
  ): NativeTopicPublisher | TypedTopicPublisher<T> {
    if (msgTypeOrQos && typeof msgTypeOrQos !== "number" && "fromBinary" in msgTypeOrQos) {
      const pub = this.inner.createPublisher(topic, ...topicQosArgs(qos));
      return new TypedTopicPublisher(pub, msgTypeOrQos);
    }
    return this.inner.createPublisher(topic, ...topicQosArgs(msgTypeOrQos));
  }

  createSubscription(
    topic: string,
    callback: (payload: Buffer | object) => void,
    callbackGroup?: import("./native-types.js").JsCallbackGroup,
    qos?: TopicQosArgument,
  ): import("./native-types.js").SubscriptionHandle;
  createSubscription<T extends object>(
    topic: string,
    callback: (msg: T) => void,
    msgType: MessageType<T>,
    callbackGroup?: import("./native-types.js").JsCallbackGroup,
    qos?: TopicQosArgument,
  ): import("./native-types.js").SubscriptionHandle;
  createSubscription(
    topic: string,
    callback: (payload: Buffer | object) => void,
    msgTypeOrGroup?:
      | MessageType<object>
      | import("./native-types.js").JsCallbackGroup,
    groupOrQos?: import("./native-types.js").JsCallbackGroup | TopicQosArgument,
    qos?: TopicQosArgument,
  ): import("./native-types.js").SubscriptionHandle {
    if (msgTypeOrGroup && "fromBinary" in msgTypeOrGroup) {
      const msgType = msgTypeOrGroup;
      const group = typeof groupOrQos === "number" ? undefined :
        groupOrQos as import("./native-types.js").JsCallbackGroup | undefined;
      const typedQos = typeof groupOrQos === "number" ? groupOrQos : qos;
      return this.inner.createSubscription(
        topic,
        (payload) => {
          const decoded = decode(msgType, payload);
          if (decoded) {
            callback(decoded);
          }
        },
        group,
        ...topicQosArgs(typedQos),
      );
    }
    return this.inner.createSubscription(
      topic,
      callback as (payload: Buffer) => void,
      msgTypeOrGroup,
      ...topicQosArgs(groupOrQos as TopicQosArgument | undefined),
    );
  }

  destroySubscription(handle: import("./native-types.js").SubscriptionHandle): void {
    this.inner.destroySubscription(handle);
  }

  waitForMessage(topic: string, timeout?: number): Buffer | null {
    return this.inner.waitForMessage(topic, timeout);
  }

  createTimer(
    period: number,
    callback: () => void,
    callbackGroup?: import("./native-types.js").JsCallbackGroup,
  ) {
    return this.inner.createTimer(period, callback, callbackGroup);
  }

  createWallTimer(
    period: number,
    callback: () => void,
    callbackGroup?: import("./native-types.js").JsCallbackGroup,
  ) {
    return this.inner.createWallTimer(period, callback, callbackGroup);
  }

  cancelTimer(handle: import("./native-types.js").TimerHandle) {
    return this.inner.cancelTimer(handle);
  }

  createService(
    serviceName: string,
    handler: (body: Buffer) => Buffer,
    callbackGroup?: import("./native-types.js").JsCallbackGroup,
    qosDepth?: number,
  ) {
    return this.inner.createService(
      serviceName,
      handler,
      callbackGroup,
      qosDepth,
    );
  }

  destroyService(handle: import("./native-types.js").ServiceHandle): void {
    this.inner.destroyService(handle);
  }

  createClient(serviceName: string, qosDepth?: number): NativeServiceClient;
  createClient<Req extends object, Res extends object>(
    serviceName: string,
    requestType: MessageType<Req>,
    responseType: MessageType<Res>,
    qosDepth?: number,
  ): TypedServiceClient<Req, Res>;
  createClient(
    serviceName: string,
    requestTypeOrDepth?: MessageType<object> | number,
    responseType?: MessageType<object>,
    qosDepth?: number,
  ): NativeServiceClient | TypedServiceClient<object, object> {
    if (typeof requestTypeOrDepth === "number" || requestTypeOrDepth === undefined) {
      return this.inner.createClient(serviceName, requestTypeOrDepth);
    }
    const client = this.inner.createClient(serviceName, qosDepth);
    if (responseType) {
      return new TypedServiceClient(client, requestTypeOrDepth, responseType);
    }
    return client;
  }

  createActionServer(
    actionName: string,
    handler: ActionHandler,
    callbackGroup?: NativeCallbackGroup,
    qosDepth?: number,
  ): ActionServerHandle;
  createActionServer<G extends object, F extends object, R extends object>(
    actionName: string,
    handler: ActionHandler<G, F, R>,
    goalType: MessageType<G>,
    feedbackType: MessageType<F>,
    resultType: MessageType<R>,
    callbackGroup?: NativeCallbackGroup,
    qosDepth?: number,
  ): ActionServerHandle;
  createActionServer<G extends object, F extends object, R extends object>(
    actionName: string,
    handler: ActionHandler | ActionHandler<G, F, R>,
    goalTypeOrGroup?: MessageType<G> | NativeCallbackGroup,
    feedbackTypeOrDepth?: MessageType<F> | number,
    resultType?: MessageType<R>,
    callbackGroup?: NativeCallbackGroup,
    qosDepth?: number,
  ): ActionServerHandle {
    if (!goalTypeOrGroup || !("fromBinary" in goalTypeOrGroup)) {
      return this.inner.createActionServer(
        actionName,
        handler as ActionHandler,
        goalTypeOrGroup,
        feedbackTypeOrDepth as number | undefined,
      );
    }
    if (!feedbackTypeOrDepth || typeof feedbackTypeOrDepth === "number" || !resultType) {
      throw new TypeError("typed action servers require goal, feedback and result types");
    }
    const typedHandler = handler as ActionHandler<G, F, R>;
    return this.inner.createActionServer(
      actionName,
      async (payload, ctx) => {
        const goal = goalTypeOrGroup.fromBinary(payload);
        const result = await typedHandler(goal, {
          goalId: () => ctx.goalId(),
          cancelRequested: () => ctx.cancelRequested(),
          publishFeedback: (feedback) =>
            ctx.publishFeedback(Buffer.from(encode(feedbackTypeOrDepth, feedback))),
        });
        if (!result || typeof result !== "object" || Array.isArray(result)) {
          throw new TypeError("action handler must return a single result message");
        }
        return Buffer.from(encode(resultType, result));
      },
      callbackGroup,
      qosDepth,
    );
  }

  destroyActionServer(handle: import("./native-types.js").ActionServerHandle): void {
    this.inner.destroyActionServer(handle);
  }

  createActionClient(actionName: string, qosDepth?: number): NativeActionClient;
  createActionClient<G extends object, F extends object, R extends object>(
    actionName: string,
    goalType: MessageType<G>,
    feedbackType: MessageType<F>,
    resultType: MessageType<R>,
    qosDepth?: number,
  ): TypedActionClient<G, F, R>;
  createActionClient(
    actionName: string,
    goalTypeOrDepth?: MessageType<object> | number,
    feedbackType?: MessageType<object>,
    resultType?: MessageType<object>,
    qosDepth?: number,
  ): NativeActionClient | TypedActionClient<object, object, object> {
    if (typeof goalTypeOrDepth === "number" || goalTypeOrDepth === undefined) {
      return this.inner.createActionClient(actionName, goalTypeOrDepth);
    }
    const client = this.inner.createActionClient(actionName, qosDepth);
    if (feedbackType && resultType) {
      return new TypedActionClient(
        client,
        goalTypeOrDepth,
        feedbackType,
        resultType,
      );
    }
    return client;
  }

  connectActionClient(): void {
    this.inner.connectActionClient();
  }

  shutdownHandle() {
    return this.inner.shutdownHandle();
  }

  shutdown(): void {
    this.inner.shutdown();
  }

  spinOnce(timeout?: number): boolean {
    return this.inner.spinOnce(timeout);
  }

  spin(): void {
    this.inner.spin();
  }

  start(): void {
    this.inner.start();
  }

  stop(): void {
    this.inner.stop();
  }

  wait(): void {
    this.inner.wait();
  }

  /** Native napi handle. */
  asNative(): NativeNode {
    return this.inner;
  }
}
