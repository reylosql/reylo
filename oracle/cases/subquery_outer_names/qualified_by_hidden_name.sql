-- users.name inside a LATERAL subquery that reads users as u: the name users is the outer null-extended reading's.
select c.name from posts q left join users on false cross join lateral (select users.name from users u) c
