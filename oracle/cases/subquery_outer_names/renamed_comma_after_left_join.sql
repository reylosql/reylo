-- As renamed_left_join, the LATERAL subquery a comma item after the join.
select c.name, q.id from posts q left join users s on s.id = q.user_id and false, lateral (select name from users u (a, b) where u.a = q.user_id) c
