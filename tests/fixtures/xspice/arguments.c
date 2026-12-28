/* A d_cosim model that prints the arguments it gets, each in a line `sim <...>` or `lib <...>`.
 * Built by the tests of src/spice/xspice.rs. */
#include <stdio.h>
#include "cosim_types.h"

static void in_fn(struct co_info *info, unsigned int bit, Digital_t *value) {
    (void)info;
    (void)bit;
    (void)value;
}

static void step(struct co_info *info) { (void)info; }

void Cosim_setup(struct co_info *info) {
    for (unsigned int i = 0; i < info->sim_argc; i++)
        fprintf(stderr, "sim <%s>\n", info->sim_argv[i]);
    for (unsigned int i = 0; i < info->lib_argc; i++)
        fprintf(stderr, "lib <%s>\n", info->lib_argv[i]);
    info->in_count = 0;
    info->out_count = 1;
    info->inout_count = 0;
    info->step = step;
    info->in_fn = in_fn;
    info->cleanup = 0;
    info->method = Normal;
}
