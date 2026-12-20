// Private bundled-library fixture for the Linux GPU-probe regression.
// It is linked into the micro llama-server stand-in below with no RPATH/RUNPATH, so the
// dynamic loader can find it only through the child's LD_LIBRARY_PATH.
#ifndef PROBE_DEVICE_NAME
#define PROBE_DEVICE_NAME "RTX 397 Fixture"
#endif

const char *probe_device_name(void) { return PROBE_DEVICE_NAME; }
int probe_free_mib(void) { return 6000; }
