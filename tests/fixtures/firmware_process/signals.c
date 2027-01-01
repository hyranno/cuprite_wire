/* A firmware that gets a signal every millisecond, as from the scheduler of some RTOS built for the computer, also
 * while it waits for its inputs. tests/firmware_process.rs runs it with examples/firmware_process/link_host.c. */
#include <signal.h>
#include <stdint.h>
#include <sys/time.h>

#include "link_host.h"

static void on_tick(int signal_number) {
    (void)signal_number;
}

int main(void) {
    /* Without SA_RESTART, so that the signal interrupts the calls of the system. */
    struct sigaction action = {.sa_handler = on_tick};
    struct itimerval period = {.it_interval = {.tv_usec = 1000}, .it_value = {.tv_usec = 1000}};
    uint16_t inputs = 0;

    link_open();
    sigaction(SIGALRM, &action, NULL);
    setitimer(ITIMER_REAL, &period, NULL);
    for (;;) {
        uint16_t outputs = inputs;
        link_exchange(&outputs, sizeof outputs, &inputs, sizeof inputs);
    }
}
