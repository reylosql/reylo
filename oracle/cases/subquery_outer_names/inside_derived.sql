-- The renamed_left_join statement as a derived table, which the resolver also follows into.
select d.name from (select c.name from posts q left join users s on false cross join lateral (select name from users u (a, b)) c) d
