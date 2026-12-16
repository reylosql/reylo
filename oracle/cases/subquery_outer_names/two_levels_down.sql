-- A derived table inside the LATERAL subquery reads the bare name from two queries up.
select c.name from posts q left join users s on false cross join lateral (select d.name from (select name from users u (a, b)) d) c
