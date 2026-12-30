select (select u.doc from (select (select o.total as total for json path) as doc union all select N'[]') u for json path) as docs from orders o
