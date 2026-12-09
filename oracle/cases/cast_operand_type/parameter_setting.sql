select coalesce(current_setting(:name, true), 'off')::boolean as b
