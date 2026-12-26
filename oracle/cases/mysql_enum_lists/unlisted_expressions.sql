select coalesce(st, 'none') as filled, nullif(st, 'void') as kept, json_object('st', st) as built, max(st) over () as latest, case when id = 1 then 'x' else st end as mixed from loose
