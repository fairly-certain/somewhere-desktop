package dev.fairlycertain.somewhere;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import dev.fairlycertain.somewhere.UsbLinkLocalDiscovery.Candidate;
import java.util.Arrays;
import java.util.Collections;
import org.junit.Test;

public final class UsbLinkLocalDiscoveryTest {
    @Test
    public void interfaceAllowlistRejectsWifiCellularAndBridges() {
        assertTrue(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("usb0"));
        assertTrue(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("rndis0"));
        assertTrue(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("ncm0"));
        assertTrue(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("eth0"));
        assertTrue(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("enx001122334455"));

        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("wlan0"));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("rmnet0"));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("tun0"));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("br-lab"));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName("lo"));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName(""));
        assertFalse(UsbLinkLocalDiscovery.isEligibleUsbInterfaceName(null));
    }

    @Test
    public void validatesRfc3927Section21AndExcludesMetadata() {
        assertTrue(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.121.132"));
        assertTrue(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.1.0"));
        assertTrue(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.10.255"));
        assertTrue(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.254.255"));

        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.0.5"));
        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.255.5"));
        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.169.254"));
        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.170.2"));
        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("192.168.0.10"));
        assertFalse(UsbLinkLocalDiscovery.isUsableLinkLocalV4("169.254.01.5"));
    }

    @Test
    public void selectsOnlyUnambiguousEligibleUsbInterface() {
        assertEquals(
                "169.254.121.132",
                UsbLinkLocalDiscovery.selectUnambiguousIpv4(
                        Arrays.asList(
                                new Candidate("wlan0", "169.254.50.10"),
                                new Candidate("usb0", "169.254.121.132"))));

        // Ambiguous two eligible USB interfaces must fail closed.
        assertNull(
                UsbLinkLocalDiscovery.selectUnambiguousIpv4(
                        Arrays.asList(
                                new Candidate("usb0", "169.254.121.132"),
                                new Candidate("eth0", "169.254.121.133"))));

        // Non-eligible interface alone fails closed.
        assertNull(
                UsbLinkLocalDiscovery.selectUnambiguousIpv4(
                        Collections.singletonList(new Candidate("wlan0", "169.254.50.10"))));
    }
}
