-- An object of a group whose key is an expression, beside sums past a double's digits: what the expression
-- reads is a column of the rows it groups, and the server takes it nowhere beside the group's values.
select
  (select isnull(e.region, N'none') as region, cast(o.id % 2 as bit) as odd, sum(o.total) as total, count_big(*) as n from orders o join events e on e.id = o.id group by isnull(e.region, N'none'), cast(o.id % 2 as bit) for json path) as by_region,
  (select case when o.meta is null then N'plain' else upper(o.meta) end as kind, max(o.total) as most from orders o group by case when o.meta is null then N'plain' else upper(o.meta) end for json path) as by_kind,
  (select coalesce(d.doc, N'[]') as doc, count(*) as n from documents d group by coalesce(d.doc, N'[]') for json path) as by_doc
