-- The same of the statement's own groups.
select json_object('region': isnull(e.region, N'none'), 'total': sum(o.total), 'last': max(o.id)) as doc from orders o join events e on e.id = o.id group by isnull(e.region, N'none')
