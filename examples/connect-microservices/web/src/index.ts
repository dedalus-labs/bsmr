//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Calls the greeter service through the client generated from the shared proto directory.

import { createClient } from "@connectrpc/connect";
import { createConnectTransport } from "@connectrpc/connect-web";
import { GreeterService } from "./gen/shop/greeter/v1/greeter_pb.js";

/**
 * Greet a customer through the greeter service.
 *
 * @param baseUrl - The greeter service's base URL.
 * @param name - The customer's name.
 * @returns The greeting the service composed.
 */
export async function greet(baseUrl: string, name: string): Promise<string> {
  const client = createClient(GreeterService, createConnectTransport({ baseUrl }));
  return (await client.greet({ name })).greeting;
}
