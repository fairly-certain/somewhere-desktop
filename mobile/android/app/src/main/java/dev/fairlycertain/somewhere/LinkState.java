package dev.fairlycertain.somewhere;

/**
 * What the status pill says about a running session, from the viewer's stats. The last picture
 * stays on screen after a session ends, so the pill is the only sign that it has.
 */
final class LinkState {
    enum Shown { WAITING, LIVE, RECONNECTING, ENDED }

    private boolean hostReached;

    /** Forget the previous session. Call when a new one starts. */
    void reset() {
        hostReached = false;
    }

    /**
     * @param status the viewer's link status, as in {@code link_status_str}
     * @param peerAddr the host's address, or null when there is no connection
     */
    Shown update(String status, String peerAddr) {
        if (peerAddr != null) {
            hostReached = true;
        } else if (hostReached) {
            return Shown.ENDED;
        }
        switch (status) {
            case "live":
            case "idle_skipping":
            case "degraded":
                return Shown.LIVE;
            case "reconnecting":
                return Shown.RECONNECTING;
            default:
                return Shown.WAITING;
        }
    }
}
