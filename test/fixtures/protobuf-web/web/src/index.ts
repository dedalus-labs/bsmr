import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import { createClient, type Transport } from "@connectrpc/connect";
import { GreetRequestSchema, GreetService } from "./gen/greet/v1/greet_pb.js";

export async function greet(transport: Transport, name: string): Promise<string> {
  const client = createClient(GreetService, transport);
  const response = await client.greet(create(GreetRequestSchema, { name }));
  return response.greeting;
}

export function roundTrip(name: string): string {
  const bytes = toBinary(GreetRequestSchema, create(GreetRequestSchema, { name }));
  return fromBinary(GreetRequestSchema, bytes).name;
}
