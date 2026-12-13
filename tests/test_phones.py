from hotspot_share.phones import MAX_NAME, clean_name


def test_clean_name_drops_control_characters() -> None:
    assert clean_name("\x1b[31mAlice\x07's\niPhone") == "[31mAlice'siPhone"


def test_clean_name_caps_the_length_and_rejects_blanks() -> None:
    assert len(clean_name("a" * 500)) == MAX_NAME
    assert clean_name("   ") is None
    assert clean_name(42) is None
