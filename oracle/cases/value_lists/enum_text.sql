select level, level::text as t, coalesce(level::text, 'none') as c from tasks
