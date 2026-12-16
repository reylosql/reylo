-- Grouping sets inside the LATERAL subquery null its key, beside a nulled reading of users.
select c.name from users s left join users z on false, lateral (select u.name from users u group by grouping sets ((u.name), ())) c
