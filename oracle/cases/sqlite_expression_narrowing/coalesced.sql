select coalesce(a, b) as x from docs where coalesce(a, b) is not null
