-- As renamed_left_join, the outer reading nulled by a RIGHT JOIN.
select c.name from users s right join posts q on false cross join lateral (select name from users u (a, b)) c
