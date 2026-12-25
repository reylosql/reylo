select case when note is not null then upper(note) else 'none' end as note, case when note is not null then max(note) else 'none' end as most from invoices group by note
