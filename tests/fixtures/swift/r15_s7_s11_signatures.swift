func open(_ path: String, _ readOnly: Bool) -> Int { 0 } // ← R15
func open(path: String, readOnly: Bool) -> Int { 0 }
func move(_ x: Int, _ y: Int) -> Int { x + y } // ← S7
func move(x: Int, y: Int) -> Int { x + y }
func store(_ key: String, value: Any) {} // ← S11
func copy(_ srcPath: String, dst: String) {} // ← S9 S9
func clamp(maxValue: Int) -> Int { maxValue } // ← S10
