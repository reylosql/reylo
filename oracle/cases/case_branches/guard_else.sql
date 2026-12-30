select note from invoices
where case when note is not null then true when paid_at is null then null else true end
