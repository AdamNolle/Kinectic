# Kinect v1 tilt control

Tilt control uses libusb 1.0 directly and opens interface 0 of the motor controller. Kinect model 1414 uses the dedicated motor device (045e:02b0). Kinect model 1473 and Kinect for Windows v1 use the Audio Array Control interface (045e:02bb, 045e:02be, or 045e:02c3, depending on firmware). Connect one Kinect for tilt control. The device needs its Kinect AC power adapter.

On Windows, place libusb-1.0.dll beside the executable or make it available to the system loader. The dedicated motor interface on a 1414, or Audio Array Control (MI_00) on a 1473, must already have a libusb-compatible driver such as WinUSB. On macOS and Linux, install libusb 1.0 and ensure your account can open the interface. The app leaves USB drivers and firmware in place. Some firmware may expose an audio interface without supporting both tilt commands.

The 1414 sends and reports angles in half degrees. The 1473 sends and reports signed whole degrees. The app clamps requests to −25° through +25°, reads the initial angle, and sends one move command if needed. It reports a move as successful after two consecutive measurements within 1° of the target, with no moving flag on a 1414. Verification waits up to about six seconds. A timeout reports the measured angle or the USB feedback error.


On the connected 1473 controller, a move from 0° to 4° and back to 0° was verified with independent feedback reads. The 1414 protocol has not been tested on hardware.
