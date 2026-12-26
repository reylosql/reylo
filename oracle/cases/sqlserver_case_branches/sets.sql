select case when status is null then 'all' else status end as status, case when status = 'paid' then paid_on else '2020-01-01' end as at from invoices group by rollup (status, paid_on)
