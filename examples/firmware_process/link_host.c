/* The link of a firmware to cuprite_wire's `FirmwareProcess`, to copy into a project with link_host.h.
 *
 * It knows nothing of the board, and needs only POSIX sockets. Compile it with the headers of the computer, also where
 * the RTOS compiles the firmware with its own. doc/cosimulation.md, section 4.7. */
#include "link_host.h"

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>

/* Without it (older macOS), a send after the end of the test ends the program by SIGPIPE, which is as good. */
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif

static int link_fd = -1;

static void fail(const char *message) {
    fprintf(stderr, "link_host: %s\n", message);
    exit(1);
}

void link_open(void) {
    const char *port = getenv("CUPRITE_FIRMWARE_PORT");
    struct sockaddr_in address = {.sin_family = AF_INET};
    int on = 1;

    if (port == NULL)
        fail("CUPRITE_FIRMWARE_PORT is not set: start the program with FirmwareProcess");
    address.sin_port = htons((uint16_t)atoi(port));
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    link_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (link_fd < 0 || connect(link_fd, (struct sockaddr *)&address, sizeof address) != 0)
        fail("cannot connect to the test");
    /* Without it, each exchange may wait for tens of milliseconds. */
    setsockopt(link_fd, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
}

/* Whether a call of the system that returned `count` is to be made again: a signal, such as the tick of an RTOS, has
 * interrupted it. Ends the program if the link is closed. */
static int interrupted(ssize_t count) {
    if (count > 0)
        return 0;
    if (count < 0 && errno == EINTR)
        return 1;
    fail("the test has ended");
    return 0;
}

void link_exchange(const void *outputs, size_t outputs_size, void *inputs, size_t inputs_size) {
    const char *from = outputs;
    char *to = inputs;
    ssize_t count;

    if (link_fd < 0)
        fail("link_exchange is called before link_open");
    while (outputs_size > 0) {
        count = send(link_fd, from, outputs_size, MSG_NOSIGNAL);
        if (interrupted(count))
            continue;
        from += count;
        outputs_size -= (size_t)count;
    }
    while (inputs_size > 0) {
        count = recv(link_fd, to, inputs_size, 0);
        if (interrupted(count))
            continue;
        to += count;
        inputs_size -= (size_t)count;
    }
}
