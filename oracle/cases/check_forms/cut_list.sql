select name from members2 where kind = any (array['service']::varchar(3)[])
