select jsonb_build_object('v', (select s.* from solo_json s limit 1)::jsonb, 'w', to_jsonb((select s.* from solo s limit 1))) as doc
