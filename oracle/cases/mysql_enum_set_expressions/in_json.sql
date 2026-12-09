select json_object('prev', lag(role) over (order by id), 'prev_perms', lag(perms) over (order by id)) as o from users
