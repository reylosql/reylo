select k from (select 'a' as k from orgs except select code from padded where id = 1) x union all select N'other'
