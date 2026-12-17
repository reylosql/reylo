update tt set qty = 1 where true returning jsonb_build_object('tag', tag, 'old', to_jsonb(old), 'new', to_jsonb(new), 'ot', old.tag, 'nt', new.tag) as doc
