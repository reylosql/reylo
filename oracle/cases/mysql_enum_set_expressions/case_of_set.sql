select case when id = 1 then perms end as maybe_perms, case when id = 1 then perms else 'read' end as perms_or_text from users
