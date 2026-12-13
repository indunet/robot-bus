package org.indunet.robot.bus;

import com.sun.jna.StringArray;
import java.util.Collections;
import java.util.List;

/** Options for starting a {@link Broker} (maps to C {@code RobotBusBrokerOptions}). */
public final class BrokerOptions {
    private final String messageXsubBind;
    private final String messageXpubBind;
    private final String serviceFrontendBind;
    private final String serviceBackendBind;
    private final String actionFrontendBind;
    private final String actionBackendBind;
    private final String apiListen;
    private final String consoleListen;
    private final boolean tcpOnly;
    private final boolean noConsole;
    private final String brokerId;
    private final int domainId;
    private final String advertiseHost;
    private final List<String> peers;
    private final boolean noDocs;

    /** Keep-alive for native {@code char**} peer arrays until {@link Broker} start returns. */
    private transient StringArray peersNative;

    public BrokerOptions() {
        this(null, null, null, null, null, null, null, null, false, false);
    }

    public BrokerOptions(
            String messageXsubBind,
            String messageXpubBind,
            String serviceFrontendBind,
            String serviceBackendBind,
            String actionFrontendBind,
            String actionBackendBind,
            String apiListen,
            String consoleListen,
            boolean tcpOnly,
            boolean noConsole) {
        this(
                messageXsubBind,
                messageXpubBind,
                serviceFrontendBind,
                serviceBackendBind,
                actionFrontendBind,
                actionBackendBind,
                apiListen,
                consoleListen,
                tcpOnly,
                noConsole,
                null,
                0,
                null,
                null,
                false);
    }

    public BrokerOptions(
            String messageXsubBind,
            String messageXpubBind,
            String serviceFrontendBind,
            String serviceBackendBind,
            String actionFrontendBind,
            String actionBackendBind,
            String apiListen,
            String consoleListen,
            boolean tcpOnly,
            boolean noConsole,
            String brokerId,
            int domainId,
            String advertiseHost,
            List<String> peers,
            boolean noDocs) {
        this.messageXsubBind = messageXsubBind;
        this.messageXpubBind = messageXpubBind;
        this.serviceFrontendBind = serviceFrontendBind;
        this.serviceBackendBind = serviceBackendBind;
        this.actionFrontendBind = actionFrontendBind;
        this.actionBackendBind = actionBackendBind;
        this.apiListen = apiListen;
        this.consoleListen = consoleListen;
        this.tcpOnly = tcpOnly;
        this.noConsole = noConsole;
        this.brokerId = brokerId;
        this.domainId = domainId;
        this.advertiseHost = advertiseHost;
        this.peers = peers;
        this.noDocs = noDocs;
    }

    public String getMessageXsubBind() {
        return messageXsubBind;
    }

    public String getMessageXpubBind() {
        return messageXpubBind;
    }

    public String getServiceFrontendBind() {
        return serviceFrontendBind;
    }

    public String getServiceBackendBind() {
        return serviceBackendBind;
    }

    public String getActionFrontendBind() {
        return actionFrontendBind;
    }

    public String getActionBackendBind() {
        return actionBackendBind;
    }

    public String getApiListen() {
        return apiListen;
    }

    public String getConsoleListen() {
        return consoleListen;
    }

    public boolean isTcpOnly() {
        return tcpOnly;
    }

    public boolean isNoConsole() {
        return noConsole;
    }

    public boolean isNoDocs() {
        return noDocs;
    }

    public String getBrokerId() {
        return brokerId;
    }

    public List<String> getPeers() {
        return peers == null ? Collections.emptyList() : peers;
    }

    public int getDomainId() {
        return domainId;
    }

    public String getAdvertiseHost() {
        return advertiseHost;
    }

    RobotBusC.BrokerOptions toNative() {
        RobotBusC.BrokerOptions o = new RobotBusC.BrokerOptions();
        o.messageXsubBind = messageXsubBind;
        o.messageXpubBind = messageXpubBind;
        o.serviceFrontendBind = serviceFrontendBind;
        o.serviceBackendBind = serviceBackendBind;
        o.actionFrontendBind = actionFrontendBind;
        o.actionBackendBind = actionBackendBind;
        o.apiListen = apiListen;
        o.consoleListen = consoleListen;
        o.tcpOnly = tcpOnly ? 1 : 0;
        o.noConsole = noConsole ? 1 : 0;
        o.brokerId = brokerId;
        o.domainId = domainId;
        o.advertiseHost = advertiseHost;
        if (peers != null && !peers.isEmpty()) {
            peersNative = new StringArray(peers.toArray(new String[0]));
            o.peers = peersNative;
            o.peerCount = peers.size();
        }
        o.noDocs = noDocs ? 1 : 0;
        o.write();
        return o;
    }
}
