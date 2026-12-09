select coalesce(current_setting('x.y', true), '1')::int as n
