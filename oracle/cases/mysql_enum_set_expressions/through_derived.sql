select d.prev, d.always from (select lag(role) over (order by id) as prev, case when id > 0 then perms else perms end as always from users) d
