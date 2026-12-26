update payments set status = :next where status = :s returning id, status
