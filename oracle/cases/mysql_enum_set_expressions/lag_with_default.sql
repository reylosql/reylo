select lag(role, 1, 'guest') over (order by id) as prev, lag(perms, 1, 'read') over (order by id) as prev_perms, lag(role, 1, status) over (order by id) as prev_or_status from users
