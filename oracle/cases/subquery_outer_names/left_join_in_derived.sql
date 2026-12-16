-- No set operation: the bare name reads a derived table's column a LEFT JOIN inside it nulls, beside another reading of users.
select c.name from (select v.name from posts p left join users v on false) s, lateral (select name from users u (a, b)) c
