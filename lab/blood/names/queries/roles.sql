select id, "userRole", roles from "type" where "userRole" = :role and roles && :roles::"UserRole"[] order by id
