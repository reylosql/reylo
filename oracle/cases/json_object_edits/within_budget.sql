select to_jsonb(a) - 'qty' as a, to_jsonb(b) - 'qty' as b, to_jsonb(c) - 'qty' as c, jsonb_build_object('cost', a.cost) as d from amounts a, amounts b, amounts c limit 5
