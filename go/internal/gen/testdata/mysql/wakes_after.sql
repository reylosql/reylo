select id from users where time(created_at) > :after order by id
