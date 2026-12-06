//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Serves GreeterService and asks the catalog service for today's featured item.
package main

import (
	"context"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"

	"connectrpc.com/connect"

	catalogv1 "example.com/shop/gen/shop/catalog/v1"
	"example.com/shop/gen/shop/catalog/v1/catalogv1connect"
	greeterv1 "example.com/shop/gen/shop/greeter/v1"
	"example.com/shop/gen/shop/greeter/v1/greeterv1connect"
)

type greeter struct {
	catalog catalogv1connect.CatalogServiceClient
}

// Greet names the customer and the item the catalog service features.
func (g greeter) Greet(ctx context.Context, request *connect.Request[greeterv1.GreetRequest]) (*connect.Response[greeterv1.GreetResponse], error) {
	featured, err := g.catalog.Feature(ctx, connect.NewRequest(&catalogv1.FeatureRequest{}))
	if err != nil {
		return nil, err
	}
	greeting := fmt.Sprintf("Hello, %s. Today's pick is %s.", request.Msg.GetName(), featured.Msg.GetItem())
	return connect.NewResponse(&greeterv1.GreetResponse{Greeting: greeting}), nil
}

func main() {
	listen := flag.String("listen", "127.0.0.1:8081", "address to serve on")
	catalog := flag.String("catalog", "http://127.0.0.1:8082", "base URL of the catalog service")
	flag.Parse()
	mux := http.NewServeMux()
	mux.Handle(greeterv1connect.NewGreeterServiceHandler(greeter{
		catalog: catalogv1connect.NewCatalogServiceClient(http.DefaultClient, *catalog),
	}))
	listener, err := net.Listen("tcp", *listen)
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println("greeter listening on", listener.Addr())
	log.Fatal(http.Serve(listener, mux))
}
