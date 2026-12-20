select json_agg(s.x) as j, sum(s.x) as t from (select count(*) over () as x from customers) s
