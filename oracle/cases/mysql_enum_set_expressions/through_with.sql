with w as (select id, role, perms from users) select lag(role) over (order by id) as prev, lag(perms) over (order by id) as prev_perms from w
