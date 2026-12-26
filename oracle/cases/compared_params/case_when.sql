select id, case status when :s then 1 else 2 end as rank from payments
