select id from users where age = coalesce(:age::nullable(int), age) and id > coalesce(:age::nullable(int), 0)
