insert into m values (:id, 1, true, 1) on conflict (id) do update set x = excluded.x returning to_jsonb(old) as o
