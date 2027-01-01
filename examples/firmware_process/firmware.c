/* A firmware that regulates the circuit of `pwm_dac_firmware` to 1.0 V, as a program for the computer.
 * tests/firmware_process.rs runs it. With an RTOS, `main` is the scheduler with its simulated clock, and
 * `link_step` is called by a timer. */
#include <stdint.h>

#include "link_host.h"

struct outputs {
    uint64_t time_us;
    uint16_t duty; /* 0 to 1000 */
    uint8_t unused[6]; /* the padding, written out */
} outputs;

struct inputs {
    uint16_t adc; /* 12 bits, 3.3 V */
} inputs;

/* Called every 5 us, from time 0. */
static void link_step(uint64_t time_us) {
    outputs.time_us = time_us;
    link_exchange(&outputs, sizeof outputs, &inputs, sizeof inputs);
}

/* Called every 20 us. */
static void control_step(void) {
    static int32_t integral;

    integral += (1241 - (int32_t)inputs.adc) * 20;
    if (integral < 0)
        integral = 0;
    if (integral > 65535)
        integral = 65535;
    outputs.duty = (uint16_t)(integral * 1000LL / 65535);
}

int main(void) {
    link_open();
    for (uint64_t time_us = 0;; time_us += 5) {
        link_step(time_us);
        if (time_us % 20 == 0)
            control_step();
    }
}
