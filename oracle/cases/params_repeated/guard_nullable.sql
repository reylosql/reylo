select id from users where (:min::nullable(int) is null or age > :min::nullable(int))
