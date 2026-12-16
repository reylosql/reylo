select sum(s.x) as s from (select 1 as x from customers order by max(id)) s
