select jsonb_build_object('event', case kind when 'comment' then jsonb_build_object('body', body) when 'follow' then jsonb_build_object('followed', followed) end) as nested from activity
