with d as (select to_jsonb(t) as doc from amounts t) select d.doc - 'qty' as doc from d
