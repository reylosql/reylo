select case when due_on is null then 'zero' else 'set' end as due, if(due_on is not null, due_on, '2020-01-01') as at from invoices
