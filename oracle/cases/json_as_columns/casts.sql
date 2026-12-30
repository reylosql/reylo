select feeling, fits, tint, home, jsonb_build_object('feeling', feeling, 'fits', fits, 'tint', tint, 'home', home) as doc, json_agg(u) over () as rows from users u
