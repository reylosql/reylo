select jsonb_build_object('t', coalesce((select f.* from first_title() f), ''), 'v', coalesce((select r.* from jsonb_to_recordset('[{"v": 1.5}]') r(v numeric)), 0)) as doc
