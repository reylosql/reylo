update payments p set customer_id = case when p.fkp is null then 0 else p.fkp end returning customer_id
