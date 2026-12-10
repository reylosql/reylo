select role, lag(role) over (order by id) as prev, lead(status) over (order by id) as next_status from users
