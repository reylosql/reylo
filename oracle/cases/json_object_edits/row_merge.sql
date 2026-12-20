select (to_jsonb(a) - 'qty' - 'bucket') || jsonb_build_object('bucket', a.id, 'check', a.ok) as doc from amounts a
