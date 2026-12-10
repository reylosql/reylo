select array_agg(a order by a) as xs from other where a is not null
