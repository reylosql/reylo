select array_agg(a) as xs, count(*) as c from other where a is not null having count(*) > 0
