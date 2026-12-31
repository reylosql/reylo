insert into people (id, home) select :id, input.home from :input::row(home known_address) as input
