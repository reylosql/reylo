-- z.name inside a LATERAL subquery whose join alias hides its own tables reads the outer null-extended z.
select c.name from users s left join users z on false cross join lateral (select z.name from (users y join posts p on true) j) c
