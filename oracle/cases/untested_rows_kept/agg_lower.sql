select array_agg(lower(a)) as xs from other where lower(a) is not null
