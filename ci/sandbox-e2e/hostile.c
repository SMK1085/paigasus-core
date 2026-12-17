// SPDX-License-Identifier: Apache-2.0
//
// SMA-925: a hostile helper for the Bash tool sandbox test. It makes one forbidden call.
// `paigasus-hostile clone-newuser` calls clone with CLONE_NEWUSER.
// `paigasus-hostile vsock` opens an AF_VSOCK socket.
// Each mode prints `denied <errno>` and exits 0 when the call fails. It prints `allowed` and
// exits 1 when the call works.
#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef AF_VSOCK
#define AF_VSOCK 40
#endif

static int report(long rc) {
  if (rc < 0) {
    printf("denied %d\n", errno);
    return 0;
  }
  printf("allowed\n");
  return 1;
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: paigasus-hostile clone-newuser|vsock\n");
    return 2;
  }
  if (strcmp(argv[1], "clone-newuser") == 0) {
    long rc = syscall(SYS_clone, CLONE_NEWUSER | SIGCHLD, 0, 0, 0, 0);
    if (rc == 0) {
      _exit(0); // The child of an allowed call.
    }
    return report(rc);
  }
  if (strcmp(argv[1], "vsock") == 0) {
    return report(socket(AF_VSOCK, SOCK_STREAM, 0));
  }
  fprintf(stderr, "unknown mode: %s\n", argv[1]);
  return 2;
}
