select id from users where (:min::nullable(integer) is null or age > :min::nullable(integer))
