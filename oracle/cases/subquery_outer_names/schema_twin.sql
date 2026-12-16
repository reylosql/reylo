-- The LATERAL subquery reads other.users, which has no name column, so its bare name is the null-extended public users.name: a reading of a table of the same name, which the resolver takes for its own.
select c.name from posts q left join users s on false cross join lateral (select name from other.users) c
