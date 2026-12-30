with y as (select o.id, (select o.total as total for json path) as doc from orders o) select (select y.doc, y.id from y where y.id = c.id for json path) as docs from orders c
