-- ARRAY over the renamed_left_join statement, whose elements are the null-extended users.name.
select array(select c.name from posts q left join users s on false cross join lateral (select name from users u (a, b)) c) as names
