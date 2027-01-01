/* The link of a firmware to cuprite_wire's `FirmwareProcess`: see link_host.c. */
#ifndef LINK_HOST_H
#define LINK_HOST_H

#include <stddef.h>

/* Connects to the test. Call it once, before the first exchange. */
void link_open(void);

/* Sends the outputs, and waits until the inputs are read. Ends the program if the test has ended. */
void link_exchange(const void *outputs, size_t outputs_size, void *inputs, size_t inputs_size);

#endif
