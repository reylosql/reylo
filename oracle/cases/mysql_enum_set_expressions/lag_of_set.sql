select lag(perms) over (order by id) as prev_perms, lead(perms, 1) over (partition by status order by id desc) as next_perms from users
