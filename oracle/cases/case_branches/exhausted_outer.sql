select case a.kind when 'comment' then 1 when 'follow' then 2 end as n from orders o left join activity a on a.id = o.id
