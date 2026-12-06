//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Serves CatalogService and asks the greeter service to welcome a customer.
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

type catalog struct {
	greeter greeterv1connect.GreeterServiceClient
}

// Feature returns today's featured item.
func (catalog) Feature(context.Context, *connect.Request[catalogv1.FeatureRequest]) (*connect.Response[catalogv1.FeatureResponse], error) {
	return connect.NewResponse(&catalogv1.FeatureResponse{Item: "oolong"}), nil
}

// Describe prefixes the stock list with the greeter service's welcome.
func (c catalog) Describe(ctx context.Context, request *connect.Request[catalogv1.DescribeRequest]) (*connect.Response[catalogv1.DescribeResponse], error) {
	welcome, err := c.greeter.Greet(ctx, connect.NewRequest(&greeterv1.GreetRequest{Name: request.Msg.GetCustomer()}))
	if err != nil {
		return nil, err
	}
	text := welcome.Msg.GetGreeting() + " In stock: oolong, sencha."
	return connect.NewResponse(&catalogv1.DescribeResponse{Text: text}), nil
}

func main() {
	listen := flag.String("listen", "127.0.0.1:8082", "address to serve on")
	greeter := flag.String("greeter", "http://127.0.0.1:8081", "base URL of the greeter service")
	flag.Parse()
	mux := http.NewServeMux()
	mux.Handle(catalogv1connect.NewCatalogServiceHandler(catalog{
		greeter: greeterv1connect.NewGreeterServiceClient(http.DefaultClient, *greeter),
	}))
	listener, err := net.Listen("tcp", *listen)
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println("catalog listening on", listener.Addr())
	log.Fatal(http.Serve(listener, mux))
}
