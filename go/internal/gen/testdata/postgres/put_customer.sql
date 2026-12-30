insert into customers select (input.customer).* from :input::row(customer customers not null) as input
