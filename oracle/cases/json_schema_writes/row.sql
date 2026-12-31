insert into orders :row::row(details jsonb not null, state text) returning id, details
