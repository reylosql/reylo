with d as (select to_jsonb(t) - 'qty' as doc from amounts t) select d.doc from d
