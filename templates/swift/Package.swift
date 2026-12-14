// swift-tools-version: 6.2
import PackageDescription

let package = Package(
	name: "PROJECT_NAME",
	platforms: [.macOS(.v26)],
	products: [
		.library(name: "PROJECT_NAMEKit", targets: ["PROJECT_NAMEKit"])
	],
	targets: [
		// The core: the project's logic. It imports no UI framework, so every rule applies,
		// and its tests, heap test and mutation testing need no UI.
		.target(name: "PROJECT_NAMEKit"),
		// The app: SwiftUI views that show the core's state and send it the user's actions.
		.executableTarget(name: "PROJECT_NAME", dependencies: ["PROJECT_NAMEKit"]),
		.testTarget(name: "PROJECT_NAMEKitTests", dependencies: ["PROJECT_NAMEKit"]),
	]
)
