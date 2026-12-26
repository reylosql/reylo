select level::text || '' as j, level::text as t, status from tasks where status = 'open'
