-- The bare name reads a derived table grouped by ROLLUP, whose grand-total row is NULL in name.
select c.name from (select name from users group by rollup (name)) s, lateral (select name from users u (a, b)) c
