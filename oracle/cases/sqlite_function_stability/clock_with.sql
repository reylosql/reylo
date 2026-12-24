with s as (select date('now', shift) as t from settings where id = 1) select distinct s.t from events e cross join s
