select case kind when 'comment' then body when 'follow' then followed::text end as event, case kind when 'comment' then kind else 'other' end as word from activity
