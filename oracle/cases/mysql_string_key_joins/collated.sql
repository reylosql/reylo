select v.id, k.id as k from v join k on k.bin = v.bin collate utf8mb4_0900_ai_ci where v.id = :id
