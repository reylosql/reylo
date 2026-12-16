-- As renamed_left_join, the outer reading nulled by a FULL JOIN.
select c.name from posts q full join users s on false cross join lateral (select name from users u (a, b)) c
