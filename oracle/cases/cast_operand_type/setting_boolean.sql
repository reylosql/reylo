select coalesce(current_setting('x.y', true), 'off')::boolean as b
