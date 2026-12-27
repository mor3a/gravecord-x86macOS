#include <pthread/qos.h>
#include <stdbool.h>

// Only called on dedicated application threads. Core Audio owns the scheduling
// policy of device callbacks. A rejected QoS request leaves the worker usable.
void gc_media_worker_qos(bool audio) {
    (void)pthread_set_qos_class_self_np(audio ? QOS_CLASS_USER_INITIATED : QOS_CLASS_UTILITY, 0);
}
