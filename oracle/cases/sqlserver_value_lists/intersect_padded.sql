select coalesce(x.k, N'none') as k from (select 'a' as k from orgs intersect select code from padded) x
