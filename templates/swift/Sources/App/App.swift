// The app. Keep it thin: views describe the core's state and send it the user's actions.

import PROJECT_NAMEKit
import SwiftUI

@main
struct PROJECT_NAMEApp: App {
	var body: some Scene {
		WindowGroup {
			Text("Exit status \(run())")
				.padding()
		}
	}
}
