"""Windows network connection discovery."""

from winrt.windows.networking.connectivity import NetworkInformation


def get_internet_connection_profile():
    return NetworkInformation.get_internet_connection_profile()


def get_connection_profiles():
    return NetworkInformation.get_connection_profiles()