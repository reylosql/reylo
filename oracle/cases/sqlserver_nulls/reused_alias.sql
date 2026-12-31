select o.note + 'x' as noted, o.note, (select max(o.id) from orders o) as last from orders o where o.note <> ''
