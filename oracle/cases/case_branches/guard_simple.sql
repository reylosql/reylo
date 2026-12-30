select note from invoices
where case false when note is not null then true when true then null end
