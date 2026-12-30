select note from invoices
where case when note is not null then 1 when paid_at is null then null else 1 end
