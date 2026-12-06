// Serves GreetService in process and calls it through the generated Connect client.
package main

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"

	"connectrpc.com/connect"

	greetv1 "example.com/shop/gen/greet/v1"
	"example.com/shop/gen/greet/v1/greetv1connect"
)

type greeter struct{}

func (greeter) Greet(_ context.Context, request *connect.Request[greetv1.GreetRequest]) (*connect.Response[greetv1.GreetResponse], error) {
	return connect.NewResponse(&greetv1.GreetResponse{Greeting: "Hello, " + request.Msg.GetName()}), nil
}

func main() {
	mux := http.NewServeMux()
	mux.Handle(greetv1connect.NewGreetServiceHandler(greeter{}))
	server := httptest.NewServer(mux)
	defer server.Close()
	client := greetv1connect.NewGreetServiceClient(server.Client(), server.URL)
	response, err := client.Greet(context.Background(), connect.NewRequest(&greetv1.GreetRequest{Name: "Ada"}))
	if err != nil {
		panic(err)
	}
	fmt.Println(response.Msg.GetGreeting())
}
