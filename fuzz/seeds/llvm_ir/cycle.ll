define void @a() !dbg !1 {
  call void @b(ptr @c)
}
define void @b() !dbg !2 {
  %1 = alloca [2048 x i8], align 1
  call void @a()
}
