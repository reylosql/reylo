select case when p.label is null then 'default' else p.label end as value from payments p
