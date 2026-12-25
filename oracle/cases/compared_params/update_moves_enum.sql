update tickets set status = :next where status = :s returning id, status
