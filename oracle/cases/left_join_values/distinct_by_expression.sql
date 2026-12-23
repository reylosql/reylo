select distinct c.id from teams t left join norms c on c.tenant = t.id where coalesce(c.code, 0) = 0
