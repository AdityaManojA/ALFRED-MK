"""tools/echo_add_wifi.py: the network block and reading the Echo's list. No adb, no Keychain."""
import tools.echo_add_wifi as w


def test_psk_matches_the_802_11i_test_vector():
    block = w.network_block("IEEE", "password")
    assert "psk=f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e" in block
    assert "password" not in block                   # only the derived key goes to the Echo


def test_odd_ssid_round_trips_through_hex():
    block = w.network_block("Aditya’s iphone", "x" * 8)
    assert w.known_on_echo(block) == {"Aditya’s iphone"}


def test_known_on_echo_reads_quoted_and_hex():
    conf = 'ctrl_interface=wlan0\nnetwork={\n\tssid="Hytz1"\n}\nnetwork={\n\tssid=4879747a32\n}\n'
    assert w.known_on_echo(conf) == {"Hytz1", "Hytz2"}
