select case when note is not null then max(note) over () else 'none' end as most, case when note is not null then lag(note, 1, note) over (order by id) else 'none' end as before from invoices
