/* SPDX-License-Identifier: AGPL-3.0-only */
#include "kfr_stream.h"

#include <stdlib.h>

struct KfrStreamSession {
    KfrClientCallbacks callbacks;
    void *context;
    int started;
};

static KfrStreamSession *create(const KfrStreamConfig *config,
                                const KfrClientCallbacks *callbacks,
                                void *context) {
    if (config == NULL || config->server_address == NULL || callbacks == NULL) {
        return NULL;
    }

    KfrStreamSession *session = malloc(sizeof(*session));
    if (session != NULL) {
        session->callbacks = *callbacks;
        session->context = context;
        session->started = 0;
    }
    return session;
}

static int32_t start(KfrStreamSession *session) {
    if (session->started) {
        return 0;
    }
    session->started = 1;
    if (session->callbacks.on_state_changed != NULL) {
        session->callbacks.on_state_changed(session->context, KFR_STREAM_STATE_STARTED);
    }
    return 0;
}

static void stop(KfrStreamSession *session) {
    if (!session->started) {
        return;
    }
    session->started = 0;
    if (session->callbacks.on_state_changed != NULL) {
        session->callbacks.on_state_changed(session->context, KFR_STREAM_STATE_STOPPED);
    }
}

static void destroy(KfrStreamSession *session) {
    free(session);
}

const KfrStreamApi *kfr_exchange_client_interface(uint32_t abi_version) {
    static const KfrStreamApi api = {create, start, stop, destroy};
    return abi_version == KFR_STREAM_ABI_VERSION ? &api : NULL;
}
