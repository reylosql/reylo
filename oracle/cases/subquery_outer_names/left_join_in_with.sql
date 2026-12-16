-- No set operation: the bare name reads a WITH query's column a LEFT JOIN inside it nulls, and users is read twice.
with s as (select v.name from posts p left join users v on false) select c.name from s, lateral (select name from users u (a, b)) c
